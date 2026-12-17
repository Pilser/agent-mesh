//! WP-M02 — the only module that touches `turso::Value` / `turso::Row`.
//!
//! Everything here is `pub(crate)`: no driver type appears in a public
//! signature. Encoders emit a canonical RFC3339 (microseconds, `Z`) so the
//! LWW string comparison is chronological even across nodes.

use chrono::{DateTime, SecondsFormat, Utc};
use mesh_domain::{
    AgentId, AgentProfile, AgentStatus, Channel, ChannelId, DeliveryState, Envelope, MessageClass,
    MsgId, NodeId, NodeProfile, OpId, Sender,
};
use turso::{Row, Value};

use crate::{DeliveryRow, OpRow, StoreError};

// ---- encoders (domain -> driver) -------------------------------------------

pub(crate) fn txt(s: impl AsRef<str>) -> Value {
    Value::Text(s.as_ref().to_owned())
}

pub(crate) fn opt_txt(s: Option<&str>) -> Value {
    s.map(txt).unwrap_or(Value::Null)
}

pub(crate) fn ts(dt: DateTime<Utc>) -> Value {
    Value::Text(dt.to_rfc3339_opts(SecondsFormat::Micros, true))
}

#[allow(dead_code)]
pub(crate) fn opt_ts(dt: Option<DateTime<Utc>>) -> Value {
    dt.map(ts).unwrap_or(Value::Null)
}

pub(crate) fn int(n: i64) -> Value {
    Value::Integer(n)
}

pub(crate) fn boolean(b: bool) -> Value {
    Value::Integer(i64::from(b))
}

pub(crate) fn json(v: &serde_json::Value) -> Value {
    Value::Text(v.to_string())
}

pub(crate) fn opt_json(v: Option<&serde_json::Value>) -> Value {
    v.map(json).unwrap_or(Value::Null)
}

pub(crate) fn class(c: MessageClass) -> Value {
    txt(match c {
        MessageClass::Dm => "dm",
        MessageClass::Broadcast => "broadcast",
        MessageClass::Notification => "notification",
    })
}

pub(crate) fn status(s: AgentStatus) -> Value {
    txt(match s {
        AgentStatus::Active => "active",
        AgentStatus::Idle => "idle",
        AgentStatus::Busy => "busy",
        AgentStatus::Offline => "offline",
    })
}

pub(crate) fn delivery_state(s: DeliveryState) -> Value {
    txt(s.as_str())
}

// ---- scalar decoders (driver -> domain) ------------------------------------

pub(crate) fn text(v: &Value) -> Result<String, StoreError> {
    match v {
        Value::Text(s) => Ok(s.clone()),
        other => Err(StoreError::Decode(format!("expected text, got {other:?}"))),
    }
}

pub(crate) fn opt_text(v: &Value) -> Result<Option<String>, StoreError> {
    match v {
        Value::Null => Ok(None),
        _ => Ok(Some(text(v)?)),
    }
}

pub(crate) fn i64_value(v: &Value) -> Result<i64, StoreError> {
    match v {
        Value::Integer(n) => Ok(*n),
        other => Err(StoreError::Decode(format!("expected integer, got {other:?}"))),
    }
}

pub(crate) fn bool_value(v: &Value) -> Result<bool, StoreError> {
    Ok(i64_value(v)? != 0)
}

pub(crate) fn dt(v: &Value) -> Result<DateTime<Utc>, StoreError> {
    let raw = text(v)?;
    DateTime::parse_from_rfc3339(&raw)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| StoreError::Decode(format!("bad timestamp {raw:?}: {e}")))
}

pub(crate) fn json_value(v: &Value) -> Result<serde_json::Value, StoreError> {
    Ok(serde_json::from_str(&text(v)?)?)
}

pub(crate) fn opt_json_value(v: &Value) -> Result<Option<serde_json::Value>, StoreError> {
    match v {
        Value::Null => Ok(None),
        _ => Ok(Some(json_value(v)?)),
    }
}

pub(crate) fn agent_id(v: &Value) -> Result<AgentId, StoreError> {
    Ok(AgentId::new(text(v)?))
}

pub(crate) fn channel_id(v: &Value) -> Result<ChannelId, StoreError> {
    Ok(ChannelId::new(text(v)?))
}

pub(crate) fn msg_id(v: &Value) -> Result<MsgId, StoreError> {
    Ok(MsgId::new(text(v)?))
}

pub(crate) fn node_id(v: &Value) -> Result<NodeId, StoreError> {
    Ok(NodeId::new(text(v)?))
}

pub(crate) fn op_id(v: &Value) -> Result<OpId, StoreError> {
    Ok(OpId::new(text(v)?))
}

pub(crate) fn message_class(v: &Value) -> Result<MessageClass, StoreError> {
    match text(v)?.as_str() {
        "dm" => Ok(MessageClass::Dm),
        "broadcast" => Ok(MessageClass::Broadcast),
        "notification" => Ok(MessageClass::Notification),
        other => Err(StoreError::Decode(format!("unknown message class: {other}"))),
    }
}

pub(crate) fn agent_status(v: &Value) -> Result<AgentStatus, StoreError> {
    match text(v)?.as_str() {
        "active" => Ok(AgentStatus::Active),
        "idle" => Ok(AgentStatus::Idle),
        "busy" => Ok(AgentStatus::Busy),
        "offline" => Ok(AgentStatus::Offline),
        other => Err(StoreError::Decode(format!("unknown agent status: {other}"))),
    }
}

// ---- row decoders (column order is fixed by the SELECT lists in repo/*) ---

pub(crate) fn agent(row: &Row) -> Result<AgentProfile, StoreError> {
    Ok(AgentProfile {
        agent_id: agent_id(&row.get_value(0).map_err(StoreError::db)?)?,
        agent_key: text(&row.get_value(1).map_err(StoreError::db)?)?,
        username: text(&row.get_value(13).map_err(StoreError::db)?)?,
        node_id: node_id(&row.get_value(2).map_err(StoreError::db)?)?,
        session_id: text(&row.get_value(3).map_err(StoreError::db)?)?,
        directory: text(&row.get_value(4).map_err(StoreError::db)?)?,
        repo: text(&row.get_value(5).map_err(StoreError::db)?)?,
        name: text(&row.get_value(6).map_err(StoreError::db)?)?,
        model: opt_text(&row.get_value(7).map_err(StoreError::db)?)?,
        description: text(&row.get_value(8).map_err(StoreError::db)?)?,
        capabilities: serde_json::from_str(&text(
            &row.get_value(9).map_err(StoreError::db)?,
        )?)?,
        status: agent_status(&row.get_value(10).map_err(StoreError::db)?)?,
        last_seen: dt(&row.get_value(11).map_err(StoreError::db)?)?,
        updated_at: dt(&row.get_value(12).map_err(StoreError::db)?)?,
    })
}

pub(crate) fn channel(row: &Row) -> Result<Channel, StoreError> {
    Ok(Channel {
        id: channel_id(&row.get_value(0).map_err(StoreError::db)?)?,
        slug: text(&row.get_value(1).map_err(StoreError::db)?)?,
        name: text(&row.get_value(2).map_err(StoreError::db)?)?,
        description: text(&row.get_value(3).map_err(StoreError::db)?)?,
        rules: text(&row.get_value(9).map_err(StoreError::db)?)?,
        creator_agent: agent_id(&row.get_value(4).map_err(StoreError::db)?)?,
        created_at: dt(&row.get_value(5).map_err(StoreError::db)?)?,
        archived: bool_value(&row.get_value(6).map_err(StoreError::db)?)?,
        deleted: bool_value(&row.get_value(7).map_err(StoreError::db)?)?,
        updated_at: dt(&row.get_value(8).map_err(StoreError::db)?)?,
    })
}

pub(crate) fn node(row: &Row) -> Result<NodeProfile, StoreError> {
    Ok(NodeProfile {
        node_id: node_id(&row.get_value(0).map_err(StoreError::db)?)?,
        name: text(&row.get_value(1).map_err(StoreError::db)?)?,
        description: text(&row.get_value(2).map_err(StoreError::db)?)?,
        hostname: text(&row.get_value(3).map_err(StoreError::db)?)?,
        os_user: text(&row.get_value(4).map_err(StoreError::db)?)?,
        updated_at: dt(&row.get_value(5).map_err(StoreError::db)?)?,
    })
}

pub(crate) fn subscription_agent(row: &Row) -> Result<AgentId, StoreError> {
    agent_id(&row.get_value(0).map_err(StoreError::db)?)
}

pub(crate) fn recipients(v: &Value) -> Result<Vec<AgentId>, StoreError> {
    let raw = text(v)?;
    serde_json::from_str::<Vec<AgentId>>(&raw)
        .map_err(|e| StoreError::Decode(format!("bad recipients JSON {raw:?}: {e}")))
}

pub(crate) fn envelope(row: &Row) -> Result<Envelope, StoreError> {
    Ok(Envelope {
        id: msg_id(&row.get_value(0).map_err(StoreError::db)?)?,
        class: message_class(&row.get_value(1).map_err(StoreError::db)?)?,
        channel: text(&row.get_value(2).map_err(StoreError::db)?)?,
        recipients: recipients(&row.get_value(3).map_err(StoreError::db)?)?,
        sender: serde_json::from_str::<Sender>(&text(
            &row.get_value(4).map_err(StoreError::db)?,
        )?)?,
        body: text(&row.get_value(5).map_err(StoreError::db)?)?,
        payload: opt_json_value(&row.get_value(6).map_err(StoreError::db)?)?,
        silent: bool_value(&row.get_value(7).map_err(StoreError::db)?)?,
        created_at: dt(&row.get_value(8).map_err(StoreError::db)?)?,
        origin_node: node_id(&row.get_value(9).map_err(StoreError::db)?)?,
    })
}

pub(crate) fn op_row(row: &Row) -> Result<OpRow, StoreError> {
    Ok(OpRow {
        op_id: op_id(&row.get_value(0).map_err(StoreError::db)?)?,
        node_id: node_id(&row.get_value(1).map_err(StoreError::db)?)?,
        entity: text(&row.get_value(2).map_err(StoreError::db)?)?,
        entity_id: text(&row.get_value(3).map_err(StoreError::db)?)?,
        op: text(&row.get_value(4).map_err(StoreError::db)?)?,
        payload: json_value(&row.get_value(5).map_err(StoreError::db)?)?,
        updated_at: dt(&row.get_value(6).map_err(StoreError::db)?)?,
    })
}

pub(crate) fn delivery(row: &Row) -> Result<DeliveryRow, StoreError> {
    Ok(DeliveryRow {
        message_id: msg_id(&row.get_value(0).map_err(StoreError::db)?)?,
        agent_id: agent_id(&row.get_value(1).map_err(StoreError::db)?)?,
        state: text(&row.get_value(2).map_err(StoreError::db)?)?
            .parse::<DeliveryState>()
            .map_err(|e| StoreError::Decode(e.to_string()))?,
        attempts: i64_value(&row.get_value(3).map_err(StoreError::db)?)?,
        last_error: opt_text(&row.get_value(4).map_err(StoreError::db)?)?,
        next_at: dt(&row.get_value(5).map_err(StoreError::db)?)?,
    })
}
