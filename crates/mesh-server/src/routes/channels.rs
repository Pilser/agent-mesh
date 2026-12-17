//! `/api/channels/*` routes: create, list, get, subscribe/unsubscribe, patch,
//! delete.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use hyper::body::Incoming;
use hyper::{Request, StatusCode};

use mesh_domain::{Channel, ChannelId, OpId};
use mesh_store::OpRow;
use serde::Deserialize;

use crate::auth::{sender_by_agent_id, sender_operator, Caller};
use crate::respond::{self, HttpResponse};
use crate::state::AppState;

#[derive(Deserialize)]
struct CreateChannel {
    slug: String,
    description: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    rules: Option<String>,
}

#[derive(Deserialize, Default)]
struct PatchChannel {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    rules: Option<String>,
}

pub async fn create(state: Arc<AppState>, caller: &Caller, req: Request<Incoming>) -> HttpResponse {
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let input: CreateChannel = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };
    if let Err(e) = mesh_domain::validate_slug(&input.slug) {
        return respond::from_domain(e);
    }
    if let Ok(Some(_)) = state.store.channel_by_slug(&input.slug).await {
        return respond::refusal(
            StatusCode::CONFLICT,
            "channel_exists",
            format!("channel '{}' already exists", input.slug),
        );
    }

    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: input.slug.clone(),
        name: input.name.unwrap_or_else(|| input.slug.clone()),
        description: input.description,
        rules: input.rules.unwrap_or_default(),
        creator_agent: caller.agent_id.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    match state.store.apply_local_channel(&ch).await {
        Ok(_) => {
            if !caller.is_operator {
                if let Err(e) = state
                    .store
                    .apply_local_subscription(&caller.agent_id, &ch.id)
                    .await
                {
                    tracing::warn!(err=%e, slug=%ch.slug, "creator auto-subscribe failed");
                }
                // Channel rules (best-effort): tell the creator the rules
                // they just set. Skipped inside when rules are empty.
                crate::routes::rules::send_rules_dm(
                    &state,
                    &ch,
                    &caller.agent_id,
                    "create",
                    &format!("You created #{}:", ch.slug),
                )
                .await;
            }
            respond::json_response(StatusCode::CREATED, &ch)
        }
        Err(e) => {
            tracing::error!(err=%e, "channel create failed");
            respond::internal()
        }
    }
}

pub async fn list(
    state: Arc<AppState>,
    caller: &Caller,
    query: &HashMap<String, String>,
) -> HttpResponse {
    let mut v = if caller.is_operator {
        match state.store.list_channels().await {
            Ok(v) => v,
            Err(_) => return respond::internal(),
        }
    } else {
        match state.store.subscribed_channels(&caller.agent_id).await {
            Ok(v) => v,
            Err(_) => return respond::internal(),
        }
    };
    if let Some(q) = query.get("q") {
        v.retain(|c| c.name.contains(q) || c.description.contains(q));
    }
    if caller.is_operator {
        respond::json_response(StatusCode::OK, &v)
    } else {
        // Agent cards are minimal: slug, name, description only (V-1/V-4).
        let cards: Vec<serde_json::Value> = v
            .iter()
            .map(|c| {
                serde_json::json!({
                    "slug": c.slug,
                    "name": c.name,
                    "description": c.description,
                })
            })
            .collect();
        respond::json_response(StatusCode::OK, &cards)
    }
}

pub async fn get(state: Arc<AppState>, caller: &Caller, slug: &str) -> HttpResponse {
    let ch = match state.store.channel_by_slug(slug).await {
        Ok(Some(ch)) => ch,
        Ok(None) => return respond::not_found(&format!("channel '{slug}'")),
        Err(_) => return respond::internal(),
    };
    if !caller.is_operator {
        match state.store.is_subscribed(&caller.agent_id, slug).await {
            Ok(true) => {}
            Ok(false) => return respond::not_member(slug),
            Err(_) => return respond::internal(),
        }
    }
    match state.store.subscribers(&ch.id.as_str()).await {
        Ok(subs) => {
            let out = serde_json::json!({
                "channel": ch,
                "subscriber_count": subs.len(),
            });
            respond::json_response(StatusCode::OK, &out)
        }
        Err(_) => respond::internal(),
    }
}

pub async fn subscribe(state: Arc<AppState>, caller: &Caller, slug: &str) -> HttpResponse {
    match state.store.channel_by_slug(slug).await {
        Ok(Some(ch)) => match state
            .store
            .apply_local_subscription(&caller.agent_id, &ch.id)
            .await
        {
            Ok(_) => {
                // Channel rules (best-effort): every successful subscribe
                // call sends the rules dm — including a re-subscribe after
                // unsubscribe and an already-subscribed no-op call.
                // Skipped for the operator caller and when rules are empty.
                if !caller.is_operator {
                    crate::routes::rules::send_rules_dm(
                        &state,
                        &ch,
                        &caller.agent_id,
                        "subscribe",
                        &format!("You subscribed to #{}:", ch.slug),
                    )
                    .await;
                }
                respond::json_response(
                    StatusCode::OK,
                    &serde_json::json!({ "status": "subscribed" }),
                )
            }
            Err(_) => respond::internal(),
        },
        Ok(None) => respond::not_found(&format!("channel '{slug}'")),
        Err(_) => respond::internal(),
    }
}

pub async fn unsubscribe(state: Arc<AppState>, caller: &Caller, slug: &str) -> HttpResponse {
    let ch = match state.store.channel_by_slug(slug).await {
        Ok(Some(c)) => c,
        Ok(None) => return respond::not_found(&format!("channel '{slug}'")),
        Err(_) => return respond::internal(),
    };
    // Unsubscribe tombstones the subscription. The store exposes no dedicated
    // remove; we reuse the replication apply path to write `deleted: true`
    // under the LWW guard and log the op so it syncs (same logical change).
    let now = Utc::now();
    let entity_id = format!("{}:{}", caller.agent_id.as_str(), ch.id.as_str());
    let op = OpRow {
        op_id: OpId::mint(),
        node_id: state.store.node_id(),
        entity: "subscription".to_owned(),
        entity_id: entity_id.clone(),
        op: "upsert".to_owned(),
        payload: serde_json::json!({
            "agent_id": caller.agent_id.as_str(),
            "channel_id": ch.id.as_str(),
            "subscribed_at": now,
            "deleted": true,
        }),
        updated_at: now,
    };
    match state.store.apply_remote_op(&op).await {
        Ok(_) => respond::json_response(
            StatusCode::OK,
            &serde_json::json!({ "status": "unsubscribed" }),
        ),
        Err(e) => {
            tracing::error!(err=%e, "unsubscribe failed");
            respond::internal()
        }
    }
}

pub async fn patch(
    state: Arc<AppState>,
    caller: &Caller,
    slug: &str,
    req: Request<Incoming>,
) -> HttpResponse {
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let input: PatchChannel = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };
    let base = match state.store.channel_by_slug(slug).await {
        Ok(Some(c)) => c,
        Ok(None) => return respond::not_found(&format!("channel '{slug}'")),
        Err(_) => return respond::internal(),
    };
    // Rules authorization: only the operator or an active member may
    // change `rules` (403 not_member, before any write — so a patch that
    // also touches other fields is refused whole when it touches rules).
    // Other fields keep the existing (no member check) behaviour.
    if input.rules.is_some() && !caller.is_operator {
        match state.store.is_subscribed(&caller.agent_id, slug).await {
            Ok(true) => {}
            Ok(false) => return respond::not_member(slug),
            Err(_) => return respond::internal(),
        }
    }
    let mut updated = base.clone();
    if let Some(name) = input.name {
        updated.name = name;
    }
    if let Some(desc) = input.description {
        updated.description = desc;
    }
    if let Some(archived) = input.archived {
        updated.archived = archived;
    }
    // `Some("")` clears the rules. Unchanged text is not a change (no
    // notification).
    let rules_change: Option<String> = match &input.rules {
        Some(new) if *new != base.rules => Some(new.clone()),
        _ => None,
    };
    if let Some(new) = &input.rules {
        updated.rules = new.clone();
    }
    updated.updated_at = Utc::now();
    match state.store.apply_local_channel(&updated).await {
        Ok(_) => {
            if let Some(new_rules) = &rules_change {
                // Notify members (warn-only; the patch already succeeded).
                let sender = if caller.is_operator {
                    sender_operator(&state.store).await
                } else {
                    match sender_by_agent_id(&state.store, &caller.agent_id).await {
                        Some(s) => s,
                        None => sender_operator(&state.store).await,
                    }
                };
                crate::routes::rules::notify_rules_updated(
                    &state,
                    &updated,
                    &sender,
                    new_rules,
                )
                .await;
            }
            respond::json_response(StatusCode::OK, &updated)
        }
        Err(e) => {
            tracing::error!(err=%e, "channel patch failed");
            respond::internal()
        }
    }
}

pub async fn delete(state: Arc<AppState>, caller: &Caller, slug: &str) -> HttpResponse {
    let ch = match state.store.channel_by_slug(slug).await {
        Ok(Some(c)) => c,
        Ok(None) => return respond::not_found(&format!("channel '{slug}'")),
        Err(_) => return respond::internal(),
    };
    if !caller.is_operator && ch.creator_agent != caller.agent_id {
        return respond::refusal(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "only the creator may delete this channel".to_owned(),
        );
    }
    match state.store.tombstone("channel", ch.id.as_str(), Utc::now()).await {
        Ok(true) => respond::json_response(
            StatusCode::OK,
            &serde_json::json!({ "status": "deleted" }),
        ),
        Ok(false) => respond::not_found(&format!("channel '{slug}'")),
        Err(_) => respond::internal(),
    }
}
