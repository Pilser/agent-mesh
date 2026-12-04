//! Serve the WP-M06 UI assets (index.html, css, js) for non-`/api`,
//! non-`/peer` GETs on the local listener. Correct content types; no path
//! traversal.

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request};

use crate::respond::HttpResponse;
use crate::state::AppState;

const FALLBACK: &str = "application/octet-stream";

pub async fn serve(state: &Arc<AppState>, req: Request<hyper::body::Incoming>) -> HttpResponse {
    if req.method() != Method::GET {
        return crate::respond::method_not_allowed();
    }

    let rel = if req.uri().path() == "/" {
        "index.html"
    } else {
        req.uri().path().trim_start_matches('/')
    };

    let root = match state.cfg.ui_dir.canonicalize() {
        Ok(r) => r,
        Err(_) => {
            // ui_dir may not exist yet; fall back to the configured path.
            state.cfg.ui_dir.clone()
        }
    };

    let candidate = root.join(rel);
    let canon = match candidate.canonicalize() {
        Ok(c) => c,
        Err(_) => return crate::respond::not_found("resource"),
    };

    // Prevent path traversal: the canonicalized file must stay under ui_dir.
    if !canon.starts_with(&root) || !canon.is_file() {
        return crate::respond::not_found("resource");
    }

    let bytes = match std::fs::read(&canon) {
        Ok(b) => b,
        Err(_) => return crate::respond::internal(),
    };
    let ctype = content_type(&canon).to_owned();

    hyper::Response::builder()
        .status(hyper::StatusCode::OK)
        .header(hyper::header::CONTENT_TYPE, ctype)
        .body(Full::new(Bytes::from(bytes)).boxed_unsync())
        .unwrap_or_else(|_| crate::respond::internal())
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "application/javascript; charset=utf-8",
        Some("mjs") => "application/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("map") => "application/json",
        _ => FALLBACK,
    }
}
