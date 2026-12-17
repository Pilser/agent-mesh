//! Route modules mirroring `api.md`: one concern per file. This module also
//! owns the two routers (local + peer) and the query-string parsing used by
//! them.

pub mod action;
pub mod agents;
pub mod channels;
pub mod messages;
pub mod nodes;
pub mod peers;
pub mod rules;
pub mod spawn;
pub mod stream;

use std::collections::HashMap;
use std::sync::Arc;

use hyper::body::Incoming;
use hyper::{Method, Request};

use crate::auth::{caller_for, peer_authorized};
use crate::respond::HttpResponse;
use crate::state::AppState;

/// Route a request on the **local** listener (`/api/*` + static UI).
pub async fn route_local(state: &Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    if req.uri().path().starts_with("/api") {
        api_route(state, req).await
    } else {
        crate::static_files::serve(state, req).await
    }
}

/// Route a request on the **peer** listener. The bearer is checked first
/// (A-2); a bad/missing secret is 401 with nothing executed.
pub async fn route_peer(state: &Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let secret = match &state.cfg.secret {
        Some(s) => s.clone(),
        None => return crate::respond::unauthorized(),
    };
    if !peer_authorized(&req, &secret) {
        return crate::respond::unauthorized();
    }

    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = query_map(req.uri().query());

    match (method.as_str(), path.as_str()) {
        ("GET", "/peer/hello") => peers::hello(state.clone(), &query).await,
        ("GET", "/peer/ops") => peers::ops_get(state.clone(), &query).await,
        ("POST", "/peer/ops") => peers::ops_post(state.clone(), req).await,
        ("GET", "/peer/snapshot") => peers::snapshot(state.clone()).await,
        ("POST", "/peer/spawn") => spawn::peer_spawn(state.clone(), req).await,
        _ => crate::respond::not_found("route"),
    }
}

/// The `/api/*` router. Path segments below `/api` drive the match.
async fn api_route(state: &Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = query_map(req.uri().query());
    let caller = caller_for(&req, state.as_ref()).await;

    let seg: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // seg[0] == "api"
    let rest = &seg[1..];

    match rest.first().copied() {
        Some("agents") => agents_route(state.clone(), &caller, &method, rest, &query, req).await,
        Some("identity") if method == Method::POST => agents::identity(state.clone(), req).await,
        Some("resolve") if method == Method::GET && rest.len() == 2 => {
            agents::resolve(state.clone(), rest[1]).await
        }
        Some("channels") => {
            channels_route(state.clone(), &caller, &method, rest, &query, req).await
        }
        Some("spawn") if method == Method::POST => spawn::spawn(state.clone(), req).await,
        Some("wake") if method == Method::POST => action::wake(state.clone(), req).await,
        Some("interrupt") if method == Method::POST => action::interrupt(state.clone(), req).await,
        Some("messages") => messages_route(state.clone(), &caller, &method, rest, &query, req).await,
        Some("replies") if method == Method::GET => messages::replies(state.clone(), &query).await,
        Some("stream") if method == Method::GET => stream::handle(state.clone(), &caller).await,
        Some("health") if method == Method::GET => peers::health(state.clone(), &query).await,
        Some("node") if method == Method::GET => nodes::get_local(state.clone()).await,
        // Body is consumed first, so `nodes::update` resolves its caller from
        // the request parts itself (same pattern as action.rs wake/interrupt);
        // the `caller` computed above is not needed here.
        Some("node") if method == Method::POST => nodes::update(state.clone(), req).await,
        Some("nodes") if method == Method::GET => nodes::list(state.clone(), &caller).await,
        Some("peers") => peers_route(state.clone(), &method, rest, &query, req).await,
        Some("sync") if rest.get(1).copied() == Some("status") && method == Method::GET => {
            peers::sync_status(state.clone()).await
        }
        _ => crate::respond::not_found("route"),
    }
}

#[allow(clippy::too_many_arguments)]
async fn agents_route(
    state: Arc<AppState>,
    caller: &crate::auth::Caller,
    method: &Method,
    rest: &[&str],
    query: &HashMap<String, String>,
    req: Request<Incoming>,
) -> HttpResponse {
    if rest.len() == 1 {
        if method == Method::GET {
            return agents::list(state.clone(), caller, query).await;
        }
        if method == Method::POST {
            return agents::register(state.clone(), req).await;
        }
        return crate::respond::method_not_allowed();
    }
    if rest.len() == 2 {
        return match *method {
            Method::GET => agents::get(state.clone(), caller, rest[1]).await,
            Method::DELETE => agents::delete(state.clone(), caller, rest[1]).await,
            _ => crate::respond::method_not_allowed(),
        };
    }
    if rest.len() == 3 && *method == Method::POST {
        return match rest[2] {
            "heartbeat" => agents::heartbeat(state.clone(), rest[1]).await,
            "username" => agents::rename(state.clone(), rest[1], req).await,
            "session" => agents::rebind(state.clone(), rest[1], req).await,
            _ => crate::respond::not_found("route"),
        };
    }
    crate::respond::not_found("route")
}

#[allow(clippy::too_many_arguments)]
async fn channels_route(
    state: Arc<AppState>,
    caller: &crate::auth::Caller,
    method: &Method,
    rest: &[&str],
    query: &HashMap<String, String>,
    req: Request<Incoming>,
) -> HttpResponse {
    if rest.len() == 1 {
        return match *method {
            Method::GET => channels::list(state.clone(), caller, query).await,
            Method::POST => channels::create(state.clone(), caller, req).await,
            _ => crate::respond::method_not_allowed(),
        };
    }
    if rest.len() == 2 {
        return match *method {
            Method::GET => channels::get(state.clone(), caller, rest[1]).await,
            Method::PATCH => channels::patch(state.clone(), caller, rest[1], req).await,
            Method::DELETE => channels::delete(state.clone(), caller, rest[1]).await,
            _ => crate::respond::method_not_allowed(),
        };
    }
    if rest.len() == 3 && *method == Method::POST {
        return match rest[2] {
            "subscribe" => channels::subscribe(state.clone(), caller, rest[1]).await,
            "unsubscribe" => channels::unsubscribe(state.clone(), caller, rest[1]).await,
            _ => crate::respond::not_found("route"),
        };
    }
    crate::respond::not_found("route")
}

async fn messages_route(
    state: Arc<AppState>,
    caller: &crate::auth::Caller,
    method: &Method,
    rest: &[&str],
    query: &HashMap<String, String>,
    req: Request<Incoming>,
) -> HttpResponse {
    if rest.len() == 1 {
        return match *method {
            Method::GET => messages::list(state.clone(), caller, query).await,
            Method::POST => messages::send(state.clone(), req).await,
            _ => crate::respond::method_not_allowed(),
        };
    }
    if rest.len() == 2 && *method == Method::GET {
        return messages::get(state.clone(), caller, rest[1]).await;
    }
    crate::respond::not_found("route")
}

async fn peers_route(
    state: Arc<AppState>,
    method: &Method,
    rest: &[&str],
    _query: &HashMap<String, String>,
    req: Request<Incoming>,
) -> HttpResponse {
    if rest.len() == 1 {
        return match *method {
            Method::GET => peers::list(state.clone()).await,
            Method::POST => peers::add(state.clone(), req).await,
            _ => crate::respond::method_not_allowed(),
        };
    }
    if rest.len() == 2 && *method == Method::DELETE {
        return peers::remove(state.clone(), rest[1]).await;
    }
    crate::respond::not_found("route")
}

/// Minimal query-string parser. Values are percent-decoded; a missing `=` is
/// treated as an empty value.
pub(crate) fn query_map(q: Option<&str>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(q) = q else { return out };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        out.insert(url_decode(k), url_decode(v));
    }
    out
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}
