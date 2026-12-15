//! WP-M05 — local + peer HTTP API, SSE, delivery worker, static UI serving.
//!
//! Composition only: wires the store, the OpenCode client, and the syncer
//! behind the routes frozen in `docs/contracts/api.md`. See
//! `docs/impl/WP-M05-server.md`.
//!
//! Module layout: one concern per file. `serve` owns bind + accept + routing,
//! `state` owns `AppState`/`ServerConfig`, `routes/*` implement the frozen API
//! surface, `delivery` runs the worker loop, and `static_files` serves the
//! WP-M06 UI assets.

mod auth;
mod delivery;
mod opencode_service;
mod respond;
mod routes;
mod serve;
mod state;
mod static_files;
mod wake;

pub use serve::{Server, ServerError};
pub use state::{AppState, ServerConfig, OPERATOR_AGENT_ID, VERSION};
