//! WP-M03 — OpenCode V2 delivery client.
//!
//! Renders an envelope and POSTs it to one local OpenCode session on loopback.
//! The only crate that speaks OpenCode. See `docs/impl/WP-M03-opencode.md`.
//!
//! Nothing here writes to the store, syncs, or mutates an envelope. Rendering is
//! local and its result is discarded after the POST.

mod client;
mod create;
mod outcome;
mod render;
mod target;

#[cfg(test)]
mod deliver_tests;
#[cfg(test)]
mod tests;

pub use client::DeliveryClient;
pub use create::{CreateSessionRequest, CreatedSession, SessionLocation, SessionModelRef};
pub use outcome::{is_terminal, Outcome};
pub use render::render_envelope;
pub use target::DeliveryTarget;
