//! WP-M02 — message repo. Messages are append-only: id is identity, no LWW,
//! no edits. Duplicate id => no row changed => false, no op logged.

use mesh_domain::Envelope;
use turso::params::Params;
use turso::Value;

use crate::open::{apply_lww, MeshStore, MsgFilter};
use crate::{convert, StoreError};

pub(crate) const MESSAGE_INSERT: &str = r#"
INSERT INTO messages (id, class, channel, recipient, sender, body, payload,
                      silent, created_at, origin_node, redacted, updated_by)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11)
ON CONFLICT(id) DO NOTHING
"#;

const MESSAGE_SELECT: &str = r#"
SELECT id, class, channel, recipient, sender, body, payload, silent, created_at, origin_node
FROM messages
"#;

pub(crate) fn message_params(e: &Envelope, updated_by: &str) -> Result<Vec<Value>, StoreError> {
    Ok(vec![
        convert::txt(e.id.as_str()),
        convert::class(e.class),
        convert::opt_txt(e.channel.as_deref()),
        match &e.recipient {
            Some(r) => convert::txt(r.as_str()),
            None => Value::Null,
        },
        convert::txt(&serde_json::to_string(&e.sender)?),
        convert::txt(&e.body),
        convert::opt_json(e.payload.as_ref()),
        convert::boolean(e.silent),
        convert::ts(e.created_at),
        convert::txt(e.origin_node.as_str()),
        convert::txt(updated_by),
    ])
}

impl MeshStore {
    /// Insert a local message. Returns false on duplicate id.
    pub async fn insert_local_message(&self, e: &Envelope) -> Result<bool, StoreError> {
        let params = message_params(e, self.node_id.as_str())?;
        let payload = serde_json::to_value(e)?;
        apply_lww(
            &self.lock().await,
            MESSAGE_INSERT,
            params,
            self.local_op("message", e.id.as_str(), "upsert", payload, e.created_at),
        )
        .await
    }

    /// Read messages matching a filter. `limit` 0 means no limit.
    pub async fn messages(&self, filter: MsgFilter) -> Result<Vec<Envelope>, StoreError> {
        let mut sql = MESSAGE_SELECT.to_string();
        sql.push_str(" WHERE 1 = 1");
        let mut params: Vec<Value> = Vec::new();
        if let Some(ch) = &filter.channel {
            sql.push_str(" AND channel = ?");
            params.push(convert::txt(ch));
        }
        if let Some(r) = &filter.recipient {
            sql.push_str(" AND recipient = ?");
            params.push(convert::txt(r.as_str()));
        }
        if let Some(cls) = filter.class {
            sql.push_str(" AND class = ?");
            params.push(convert::class(cls));
        }
        if let Some(since) = filter.since {
            sql.push_str(" AND created_at > ?");
            params.push(convert::ts(since));
        }
        sql.push_str(" ORDER BY created_at ASC");
        if filter.limit > 0 {
            sql.push_str(" LIMIT ?");
            params.push(convert::int(filter.limit as i64));
        }

        let guard = self.lock().await;
        let mut rows = guard
            .query(&sql, Params::Positional(params))
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::envelope(&row)?);
        }
        Ok(out)
    }
}
